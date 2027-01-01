// @author kongweiguang

//! Rich-text `BlockEvent` subscription routing: structural edit commits, folding toggles, table column widths, navigation, and `OverlayStack` request forwarding.
//!
//! Constraint: never silently swallow events with `_ => {}`; every `BlockEvent` variant must be explicitly matched and driven to completion.

use std::collections::HashSet;

use gmark_plugin_sdk::NoticeLevel;
use gpui::{App, AppContext as _, Context, Entity, EntityId, Window, px};

use crate::blocks::interactions::deletion_clipboard::smart_paste::PasteIntent;
use crate::blocks::{Block, BlockEvent, BlockKind, BlockRecord};
use crate::markdown::table::TableAxisKind;
use crate::tree::DocumentTree;
use crate::view_state::SharedMarkdownViewState;

use super::MarkdownView;
use super::overlays::build_table_axis_context_menu_request;

/// Complex structural events explicitly materialize the full existing tree as a fallback in virtual mode; split/merge/format/multiline paste use local authoritative range transactions,
/// so common edits no longer upgrade the whole document to full entities.
fn is_structural_block_event(event: &BlockEvent) -> bool {
    matches!(
        event,
        BlockEvent::RequestEnterCalloutBody
            | BlockEvent::RequestQuoteBreak
            | BlockEvent::RequestCalloutBreak
            | BlockEvent::RequestInsertBlockBelowWithSlashMenu
            | BlockEvent::RequestMoveBlock { .. }
            | BlockEvent::RequestReplaceCrossBlockSelection { .. }
            | BlockEvent::RequestIndent
            | BlockEvent::RequestOutdent
            | BlockEvent::RequestDowngradeNestedListItemToChildParagraph
            | BlockEvent::RequestDelete
            | BlockEvent::RequestAppendTableColumn
            | BlockEvent::RequestAppendTableRow
            | BlockEvent::RequestTableAxisAction { .. }
            | BlockEvent::RequestInsertBlockBelow { .. }
    )
}

/// Recursively collects a root block and all its child blocks, for incremental subscriptions and local runtime context refresh.
fn collect_block_subtree(entity: &Entity<Block>, cx: &App, out: &mut Vec<Entity<Block>>) {
    out.push(entity.clone());
    let children = entity.read(cx).children.clone();
    for child in &children {
        collect_block_subtree(child, cx, out);
    }
}

impl MarkdownView {
    /// Incrementally syncs `BlockEvent` subscriptions for all visible blocks and table cells in `DocumentTree`:
    /// reused entities keep their subscriptions; only unloaded entities are removed and new entities subscribed, avoiding full rebuilds on external sync.
    pub(super) fn resubscribe_blocks(&mut self, cx: &mut Context<Self>) {
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        let mut blocks: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect();
        blocks.extend(
            self.table_cells
                .values()
                .map(|binding| binding.cell.clone()),
        );
        let current_ids: std::collections::HashSet<EntityId> =
            blocks.iter().map(Entity::entity_id).collect();
        self.block_subscriptions
            .retain(|entity_id, _| current_ids.contains(entity_id));
        let owner_id = cx.entity_id();
        for block in blocks {
            let entity_id = block.entity_id();
            if self.block_subscriptions.contains_key(&entity_id) {
                continue;
            }
            block.update(cx, |blk, _| blk.set_quote_edge_owner(owner_id));
            let sub = cx.subscribe(&block, move |this, block, event, cx| {
                this.handle_block_event(entity_id, block, event, cx);
            });
            let paste_sub = cx.subscribe(&block, move |this, _block, intent: &PasteIntent, cx| {
                this.handle_block_paste_request(entity_id, *intent, cx);
            });
            self.block_subscriptions
                .insert(entity_id, vec![sub, paste_sub]);
        }
    }

    /// Removes subscriptions only for replaced/deleted entities and incrementally subscribes added or changed root subtrees, avoiding a full-tree scan on each install;
    /// marks the virtual line plan and visible cache dirty at the same time, so the second-phase viewport realigns after projection installation.
    pub(super) fn resubscribe_blocks_incremental(
        &mut self,
        removed_entities: &[EntityId],
        changed_roots: &[Entity<Block>],
        cx: &mut Context<Self>,
    ) {
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        for entity_id in removed_entities {
            self.block_subscriptions.remove(entity_id);
        }
        let mut blocks = Vec::new();
        let mut changed_root_ids = HashSet::new();
        for root in changed_roots {
            changed_root_ids.insert(root.entity_id());
            collect_block_subtree(root, cx, &mut blocks);
        }
        for binding in self.table_cells.values() {
            if changed_root_ids.contains(&binding.table_block.entity_id()) {
                blocks.push(binding.cell.clone());
            }
        }
        let owner_id = cx.entity_id();
        for block in blocks {
            let entity_id = block.entity_id();
            if self.block_subscriptions.contains_key(&entity_id) {
                continue;
            }
            block.update(cx, |blk, _| blk.set_quote_edge_owner(owner_id));
            let sub = cx.subscribe(&block, move |this, block, event, cx| {
                this.handle_block_event(entity_id, block, event, cx);
            });
            let paste_sub = cx.subscribe(&block, move |this, _block, intent: &PasteIntent, cx| {
                this.handle_block_paste_request(entity_id, *intent, cx);
            });
            self.block_subscriptions
                .insert(entity_id, vec![sub, paste_sub]);
        }
    }

    /// Consumes all `BlockEvent`s emitted by a single block (including table cells) and writes changes back to the shared document or updates view state.
    fn handle_block_event(
        &mut self,
        entity_id: EntityId,
        block: Entity<Block>,
        event: &BlockEvent,
        cx: &mut Context<Self>,
    ) {
        if is_structural_block_event(event) && !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        match event {
            // Syncs block-level undo break-group signals to the shared document merge state machine, preventing IME commits and structured edits from merging into the continuous typing group.
            BlockEvent::PrepareUndo { kind }
            | BlockEvent::PrepareUndoFromSourceSnapshot { kind, .. } => {
                self.document.record_undo_capture_kind(*kind);
            }
            BlockEvent::Changed => {
                self.active_block_id = Some(entity_id);
                let block_kind = block.read(cx).kind();
                let block_is_empty = block.read(cx).display_text().is_empty();
                let plan_block_id =
                    self.tree
                        .stable_block_record_id(entity_id)
                        .and_then(|record_id| {
                            self.rendered_virtual
                                .plan()
                                .block_id_for_record_id(record_id.as_u128())
                        });
                let plan_has_block = plan_block_id
                    .and_then(|plan_id| self.rendered_virtual.plan().row_index_for_block(plan_id))
                    .is_some();
                let is_heading = block_kind.heading_level().is_some();
                let heading_kind_changed = match plan_block_id
                    .and_then(|plan_id| self.rendered_virtual.plan().block_is_heading(plan_id))
                {
                    Some(was_heading) => was_heading != is_heading,
                    None => is_heading,
                };
                let is_table_cell = self.table_cells.contains_key(&entity_id);
                let code_line_count_changed =
                    if !is_table_cell && matches!(block_kind, BlockKind::CodeBlock { .. }) {
                        let plan_count = {
                            let plan_id = self.row_block_id_for_entity(&block, cx);
                            self.rendered_virtual.plan().code_line_count(plan_id)
                        };
                        // Refreshes the hard line offset cache after the first input so subsequent slice location and reads are O(log n) instead of a full-document scan every frame.
                        let current_count = block.update(cx, |blk, _cx| blk.code_line_count());
                        plan_count.is_some_and(|count| count != current_count)
                    } else {
                        false
                    };
                if !is_table_cell
                    && (matches!(block_kind, BlockKind::Table | BlockKind::Callout(_))
                        || heading_kind_changed
                        || code_line_count_changed
                        || block_is_empty
                        || !plan_has_block)
                {
                    self.rendered_plan_dirty = true;
                    if self.tree.is_virtual() {
                        self.visible_render_cache_dirty = true;
                    }
                }
                if let Some(binding) = self.table_cells.get(&entity_id).cloned() {
                    self.sync_table_record_from_runtime(&binding.table_block, cx);
                }
                self.commit_tree_to_shared_document(cx);
                self.refresh_workspace_link_completion(&block, cx);
                self.sync_live_cursor_and_selection(cx);
                self.sync_spellcheck_after_block_change(cx);
                self.invalidate_layout_block_entity(entity_id, cx);
                self.queue_reveal_if_offscreen(entity_id, &block, cx);
                self.remeasure_rendered_entity(entity_id, cx);
                self.request_typewriter_scroll();
            }
            BlockEvent::RequestOpenEditorContextMenu {
                position,
                clean_offset,
            } => {
                self.handle_rendered_block_context_menu(
                    entity_id,
                    &block,
                    *position,
                    *clean_offset,
                    cx,
                );
            }
            BlockEvent::SelectionChanged => {
                self.active_block_id = Some(entity_id);
                if self.pointer_block_drag.is_none() && self.cross_block_selection.is_some() {
                    self.clear_cross_block_selection(cx);
                }
                if self.table_cells.contains_key(&entity_id)
                    && self.pointer_block_drag.is_none()
                    && self.pending_sticky_header_jump.is_none()
                    && !self.has_new_rendered_user_scroll()
                {
                    // Re-checks visibility after cell keyboard/IME cursor changes; does not steal the viewport while the user is scrolling or drag-selecting.
                    self.queue_reveal_if_offscreen(entity_id, &block, cx);
                }
                self.refresh_workspace_link_completion(&block, cx);
                let prev_cursor = self.live_cursor_position;
                self.sync_live_cursor_and_selection(cx);
                // Pointer-origin clicks record forced checkpoints so Mouse Back returns
                // to the previously clicked block even when the two spots are <10 lines
                // apart; keyboard motion stays unforced for 10-line coalescing.
                self.emit_live_cursor_jump_if_moved(prev_cursor, &block, cx);
                // Selection changes only painting and focus-row keep-alive; it does not re-measure row heights or rescan spelling targets.
                // Derived state after document changes is advanced by commit finalization and shared sync entry points; selection itself triggers no scan.
                self.request_typewriter_scroll();
                self.bump_accessibility_revision();
                cx.notify();
            }
            BlockEvent::RequestFocus => {
                self.active_block_id = Some(entity_id);
                self.pending_focus_block = Some(entity_id);
                if let Some(binding) = self.table_cells.get(&entity_id).cloned()
                    && self.pending_sticky_header_jump.is_none()
                {
                    self.arm_table_cell_reveal(&binding.table_block, entity_id, binding.position);
                }
                self.refresh_workspace_link_completion(&block, cx);
                let prev_cursor = self.live_cursor_position;
                self.sync_live_cursor_and_selection(cx);
                self.emit_live_cursor_jump_if_moved(prev_cursor, &block, cx);
                self.sync_spellcheck_state(cx);
                self.request_typewriter_scroll();
                self.bump_accessibility_revision();
                cx.notify();
            }
            BlockEvent::LayoutChanged => {
                self.invalidate_layout_block_entity(entity_id, cx);
                self.remeasure_rendered_block(entity_id);
                cx.notify();
            }
            BlockEvent::RequestImageRetry => {
                cx.notify();
            }
            BlockEvent::RequestImeInteraction { interaction } => {
                self.active_block_id = Some(entity_id);
                self.pending_ime_interactions
                    .push((block, interaction.clone()));
                cx.notify();
            }
            BlockEvent::RequestClipboardFailure => {
                let msg = if crate::i18n::is_chinese(cx) {
                    "访问系统剪贴板失败，请重试。"
                } else {
                    "System clipboard operation failed; please try again."
                };
                self.queue_notice(NoticeLevel::Warning, msg, cx);
            }
            BlockEvent::RequestPasteTooLarge => {
                self.report_paste_blocked(
                    crate::blocks::interactions::deletion_clipboard::smart_paste::PasteBlockReason::InputTooLarge,
                    cx,
                );
            }
            BlockEvent::ImeCompositionStarted => {
                self.active_block_id = Some(entity_id);
                self.cancel_workspace_link_completion(cx);
                self.queue_reveal_if_offscreen(entity_id, &block, cx);
                self.remeasure_rendered_entity(entity_id, cx);
                self.bump_accessibility_revision();
                cx.notify();
            }
            BlockEvent::ImeCompositionEnded { committed } => {
                if *committed {
                    if let Some(binding) = self.table_cells.get(&entity_id).cloned() {
                        self.sync_table_record_from_runtime(&binding.table_block, cx);
                    }
                    self.commit_tree_to_shared_document(cx);
                    self.queue_reveal_if_offscreen(entity_id, &block, cx);
                }
                self.refresh_workspace_link_completion(&block, cx);
                self.remeasure_rendered_entity(entity_id, cx);
                cx.notify();
            }
            BlockEvent::ImeCompositionFinishFailed => {
                cx.notify();
            }
            BlockEvent::ToggleTaskChecked => {
                if !self.is_rendered_read_only() {
                    block.update(cx, |blk, cx| {
                        if let BlockKind::TaskListItem { checked } = &mut blk.record.kind {
                            *checked = !*checked;
                            cx.notify();
                        }
                    });
                    self.commit_tree_to_shared_document(cx);
                }
            }
            BlockEvent::RequestToggleCollapse { key, heading } => {
                self.toggle_rendered_collapse(key, *heading, cx);
            }
            BlockEvent::TableColumnLayoutChanged { key, fractions } => {
                self.view_state
                    .table_column_widths
                    .insert(key.clone(), fractions.clone());
                if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                    shared.set_table_layout(self.tab_state_id, key.clone(), fractions.clone());
                }
                self.invalidate_layout_block_entity(entity_id, cx);
                self.remeasure_rendered_entity(entity_id, cx);
                cx.notify();
            }
            BlockEvent::ResetTableColumnLayout { key } => {
                self.view_state.table_column_widths.remove(key);
                if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                    shared.remove_table_layout(self.tab_state_id, key);
                }
                self.apply_presentation_state_to_blocks(cx);
                self.invalidate_layout_block_entity(entity_id, cx);
                self.remeasure_rendered_entity(entity_id, cx);
                cx.notify();
            }
            BlockEvent::RequestNewline {
                trailing,
                insert_before,
                ..
            } => {
                if !self.is_rendered_read_only() {
                    self.insert_sibling_after_block(
                        entity_id,
                        trailing.clone(),
                        *insert_before,
                        cx,
                    );
                }
            }
            BlockEvent::RequestEnterCalloutBody => {
                self.enter_callout_body(entity_id, cx);
            }
            BlockEvent::RequestQuoteBreak => {
                self.insert_quote_break(entity_id, cx);
            }
            BlockEvent::RequestCalloutBreak => {
                self.insert_callout_break(entity_id, cx);
            }
            BlockEvent::RequestMergeIntoPrev { content } => {
                self.merge_block_into_previous(entity_id, content.clone(), cx);
            }
            BlockEvent::RequestPasteMultiline {
                leading,
                lines,
                trailing,
                split_physical_lines,
            } => {
                self.paste_multiline_into_block(
                    entity_id,
                    leading.clone(),
                    lines,
                    trailing.clone(),
                    *split_physical_lines,
                    cx,
                );
            }
            BlockEvent::RequestPasteImage {
                leading,
                source,
                trailing,
            } => {
                self.active_block_id = Some(entity_id);
                self.paste_image_into_block(
                    entity_id,
                    leading.clone(),
                    source,
                    trailing.clone(),
                    cx,
                );
            }
            BlockEvent::RequestSlashCommand {
                command,
                trigger_range,
            } => {
                self.execute_slash_command(entity_id, &block, *command, trigger_range.clone(), cx);
            }
            BlockEvent::RequestInsertSnippet {
                entry,
                trigger_range,
            } => {
                self.execute_slash_snippet(entity_id, &block, entry, trigger_range.clone(), cx);
            }
            BlockEvent::RequestEditingCommand { command } => {
                self.execute_editing_command(entity_id, &block, *command, cx);
            }
            BlockEvent::RequestInsertBlockBelowWithSlashMenu => {
                if !self.is_rendered_read_only() {
                    self.insert_paragraph_below_and_open_slash_menu(entity_id, cx);
                }
            }
            BlockEvent::RequestMoveBlock { source, placement } => {
                self.move_block_relative(*source, entity_id, *placement, cx);
            }
            BlockEvent::RequestReplaceCrossBlockSelection { text, .. } => {
                self.replace_cross_block_selection(text, cx);
            }
            BlockEvent::RequestIndent => {
                self.indent_block(entity_id, cx);
            }
            BlockEvent::RequestOutdent => {
                self.outdent_block(entity_id, cx);
            }
            BlockEvent::RequestDowngradeNestedListItemToChildParagraph => {
                self.downgrade_nested_list_item(entity_id, cx);
            }
            BlockEvent::RequestDelete => {
                if !self.is_rendered_read_only() && self.tree.root_count() > 1 {
                    let prev_entity = self
                        .tree
                        .visible_index_for_entity_id(entity_id)
                        .and_then(|idx| idx.checked_sub(1))
                        .and_then(|prev| self.tree.visible_blocks().get(prev))
                        .map(|visible| visible.entity.clone());
                    let _ = self.tree.remove_block_by_id_raw(entity_id, cx);
                    self.tree.rebuild_metadata_and_snapshot(cx);
                    self.resubscribe_blocks(cx);
                    if let Some(prev) = prev_entity {
                        let target_id = prev.entity_id();
                        prev.update(cx, |blk, cx| {
                            let end = blk.visible_len();
                            blk.move_to_with_preferred_x(end, None, cx);
                        });
                        self.focus_block_on_next_frame(target_id, cx);
                    }
                    self.commit_tree_to_shared_document(cx);
                }
            }
            BlockEvent::RequestRenderedSelectAll => {
                self.select_all_rendered_blocks(cx);
            }
            BlockEvent::RequestOpenLink {
                prompt_target,
                open_target,
            } => {
                self.open_rendered_link_target(prompt_target, open_target, cx);
            }
            BlockEvent::RequestOpenMermaidOverlay {
                preview_key,
                rendered,
            } => {
                self.open_mermaid_overlay(*preview_key, rendered, cx);
            }
            BlockEvent::RequestExportMermaidSvg(request) => {
                self.handle_export_mermaid_svg(request, cx);
            }
            BlockEvent::RequestJumpToTocHeading { target } => {
                let _ = self.jump_to_heading_block(*target, cx);
            }
            BlockEvent::RequestJumpToFootnoteDefinition { id } => {
                self.jump_to_footnote_definition(id, cx);
            }
            BlockEvent::RequestJumpToFootnoteBackref { id } => {
                self.jump_to_footnote_backref(id, cx);
            }
            BlockEvent::RequestTableCellMoveHorizontal { delta } => {
                self.move_table_cell_horizontal(entity_id, *delta, cx);
            }
            BlockEvent::RequestTableTabAdvance => {
                self.tab_advance_table_cell(entity_id, cx);
            }
            BlockEvent::RequestTableCellMoveVertical { delta } => {
                self.move_table_cell_vertical(entity_id, *delta, cx);
            }
            BlockEvent::RequestAppendTableColumn => {
                self.append_table_column(&block, cx);
            }
            BlockEvent::RequestAppendTableRow => {
                self.append_table_row_and_focus(&block, cx);
            }
            BlockEvent::RequestTableAxisPreview {
                kind,
                index,
                hovered,
            } => {
                self.preview_table_axis(entity_id, *kind, *index, *hovered, cx);
            }
            BlockEvent::RequestOpenTableAxisMenu {
                kind,
                index,
                position,
            } => {
                self.select_table_axis(entity_id, *kind, *index, cx);
                let current_alignment = (*kind == TableAxisKind::Column)
                    .then(|| {
                        block
                            .read(cx)
                            .record
                            .table
                            .as_ref()
                            .and_then(|table| table.alignments.get(*index).copied())
                    })
                    .flatten();
                let request = build_table_axis_context_menu_request(
                    *kind,
                    *index,
                    current_alignment,
                    f32::from(position.x),
                    f32::from(position.y),
                    self.is_editing_blocked(),
                    cx,
                );
                self.queue_overlay_request(request);
                cx.notify();
            }
            BlockEvent::RequestTableAxisAction {
                kind,
                index,
                action,
            } => {
                let _ = self.execute_table_axis_action(entity_id, *kind, *index, *action, cx);
            }
            BlockEvent::RequestInsertBlockBelow { command } => {
                self.insert_block_below_with_command(entity_id, *command, cx);
            }
            BlockEvent::RequestBlockMenuClipboard { action } => {
                self.execute_block_clipboard_action(entity_id, &block, *action, cx);
            }
            BlockEvent::RequestChangeCalloutVariant { variant } => {
                self.change_callout_variant(&block, *variant, cx);
            }
            BlockEvent::RequestFocusPrev { preferred_x } => {
                self.focus_adjacent_block(entity_id, false, *preferred_x, false, cx);
            }
            BlockEvent::RequestFocusNext { preferred_x } => {
                self.focus_adjacent_block(entity_id, true, *preferred_x, false, cx);
            }
            BlockEvent::RequestBlockUp => {
                self.focus_adjacent_block(entity_id, false, None, true, cx);
            }
            BlockEvent::RequestBlockDown => {
                self.focus_adjacent_block(entity_id, true, None, true, cx);
            }
        }
    }

    /// Queues a reveal when the block/cell being typed in or in IME composition is outside the current viewport, preventing the user from typing blindly off-screen.
    ///
    /// Multi-slice tables and code blocks must not fall back to the first slice's row for visibility checks, or typing in a later visible slice would wrongly jump back to slice 0.
    fn queue_reveal_if_offscreen(&mut self, entity_id: EntityId, block: &Entity<Block>, cx: &App) {
        let viewport = self.rendered_virtual.viewport_bounds();
        if f32::from(viewport.size.height) <= 1.0 {
            return;
        }
        if block.read(cx).kind().is_code_block() {
            // A single slice of an extra-long code block can reach 120 lines, far taller than the viewport; slice visibility does not mean cursor visibility,
            // and the cursor must not land in the bottom padding area, so it shares the same safe viewport boundary as the renderer's minimal correction.
            let editor_padding = cx
                .try_global::<gmark_ui::theme::ThemeManager>()
                .map(|theme| theme.current_arc().markdown_style.layout.editor_padding)
                .unwrap_or(0.0);
            let (_, bottom_padding) =
                self.rendered_vertical_padding_px(f32::from(viewport.size.height), editor_padding);
            let (safe_top, safe_bottom) =
                Self::rendered_safe_caret_bounds(viewport, bottom_padding);
            let caret_visible =
                block
                    .read(cx)
                    .active_range_or_cursor_bounds()
                    .is_some_and(|caret_bounds| {
                        caret_bounds.top() >= safe_top + px(0.5)
                            && caret_bounds.bottom() <= safe_bottom - px(0.5)
                    });
            if !caret_visible {
                self.pending_rendered_reveal_target = Some(entity_id);
            }
            return;
        }
        self.queue_non_code_reveal_if_offscreen(entity_id, block, cx);
    }

    /// Toggles the render-only folded state of the specified heading or Callout (never writes back to Markdown source).
    pub fn toggle_rendered_collapse(
        &mut self,
        key: &str,
        heading: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let current = if heading {
            self.view_state
                .collapsed_headings
                .get(key)
                .copied()
                .unwrap_or(false)
        } else {
            self.view_state
                .collapsed_callouts
                .get(key)
                .copied()
                .unwrap_or(false)
        };
        let next = !current;
        self.apply_fold_updates([(key.to_owned(), heading, next)], cx);
        next
    }

    /// Requests the `Workbench` `OverlayStack` to show the table-axis context menu at the specified window coordinates.
    pub fn open_table_axis_context_menu(
        &self,
        kind: TableAxisKind,
        index: usize,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = build_table_axis_context_menu_request(
            kind,
            index,
            None,
            anchor_x,
            anchor_y,
            self.is_editing_blocked(),
            cx,
        );
        self.emit_pane_event(
            gmark_plugin_sdk::PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request,
            },
            window,
            cx,
        );
    }

    fn insert_sibling_after_block(
        &mut self,
        entity_id: EntityId,
        trailing: crate::markdown::inline::InlineTextTree,
        insert_before: bool,
        cx: &mut Context<Self>,
    ) {
        if self.tree.is_virtual() {
            if let Some(ordinal) = self
                .tree
                .root_index_for_entity(entity_id)
                .filter(|ordinal| {
                    self.tree
                        .virtual_materialized_root(*ordinal)
                        .is_some_and(|root| root.entity_id() == entity_id)
                })
            {
                let Some(target) = self.tree.virtual_materialized_root(ordinal) else {
                    return;
                };
                let next_kind = target.read(cx).kind().newline_sibling_kind();
                let new_block =
                    cx.new(|cx| Block::with_record(cx, BlockRecord::new(next_kind, trailing)));
                let roots: Vec<Entity<Block>> = if insert_before {
                    vec![new_block.clone(), target]
                } else {
                    vec![target, new_block.clone()]
                };
                let old_start = self
                    .tree
                    .live_root_range_at(ordinal)
                    .map(|range| range.start)
                    .unwrap_or(0);
                let replacement = DocumentTree::markdown_text_for_roots(&roots, cx);
                let new_md =
                    DocumentTree::markdown_text_for_roots(std::slice::from_ref(&new_block), cx);
                let relative = if insert_before {
                    0
                } else {
                    replacement.rfind(&new_md).unwrap_or(0)
                };
                let _ = self.commit_virtual_local_root_replacement(
                    ordinal..ordinal + 1,
                    &roots,
                    Some(old_start.saturating_add(relative as u64)),
                    cx,
                );
                return;
            }
            if !self.ensure_full_tree_for_structural_command(cx) {
                return;
            }
        }
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        let next_kind = self
            .tree
            .block_entity_by_id(entity_id)
            .map(|blk| blk.read(cx).kind().newline_sibling_kind())
            .unwrap_or(BlockKind::Paragraph);
        let new_block = cx.new(|cx| Block::with_record(cx, BlockRecord::new(next_kind, trailing)));
        let new_id = new_block.entity_id();
        let insert_idx = if insert_before {
            location.index
        } else {
            location.index + 1
        };
        self.tree
            .insert_blocks_at(location.parent, insert_idx, vec![new_block], cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(new_id, cx);
        self.pending_rendered_reveal_target = Some(new_id);
        self.commit_tree_to_shared_document(cx);
    }

    /// Feishu-style left-gutter `+` action: inserts an empty paragraph below the current block and immediately opens the `/` slash command menu.
    fn insert_paragraph_below_and_open_slash_menu(
        &mut self,
        entity_id: EntityId,
        cx: &mut Context<Self>,
    ) {
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        let new_block = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        let new_id = new_block.entity_id();
        self.tree
            .insert_blocks_at(location.parent, location.index + 1, vec![new_block], cx);
        self.resubscribe_blocks(cx);
        self.pending_open_slash_menu_block = Some(new_id);
        self.focus_block_on_next_frame(new_id, cx);
        self.commit_tree_to_shared_document(cx);
    }
}
