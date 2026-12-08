// @author kongweiguang

//! Command dispatch, outline/line jumping, save/reload/discard, and split-pane forking
//! for [`TypstDocumentView`].

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_document_core::TextEncoding;
use gmark_plugin_sdk::workspace_commands::{
    parse_jump_line_command, parse_outline_jump_command, parse_path_deleted_command,
    parse_path_renamed_command,
};
use gmark_plugin_sdk::{
    CommandDispatchResult, DiscardOutcome, DocumentCommand, NoticeLevel, PaneItemEvent, PaneItemId,
    PreparedSave, SaveMode,
};
use gmark_plugin_source::SourceSurfaceView;
use gpui::{App, AppContext as _, Context, Entity, SharedString, Window};

use super::{TypstDocumentView, TypstViewMode};
use crate::i18n::TypstStrings;
use crate::preview::layout::TypstFitMode;

/// Custom document command prefix used by the workbench to deliver a Save As target path.
pub const SAVE_AS_PATH_COMMAND_PREFIX: &str = "document:save_as_path:";

impl TypstDocumentView {
    /// Forks a sibling [`TypstDocumentView`] sharing the same underlying `DocumentController`.
    pub fn fork_document_view(
        entity: &Entity<Self>,
        next_id: PaneItemId,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (state, hooks, source) = {
            let current = entity.read(cx);
            (
                current.serialize_view_state(cx),
                current.hooks.clone(),
                current.source.clone(),
            )
        };
        let config = Self::source_config(next_id, &hooks);
        let forked_source = SourceSurfaceView::fork_entity(&source, config, cx)?;
        forked_source.update(cx, |src, cx| src.restore_view_state(&state, cx));
        Ok(cx.new(|cx| Self::from_source_entity(next_id, forked_source, Some(&state), hooks, cx)))
    }

    /// Dispatches semantic [`DocumentCommand`]s across source editor and Typst preview.
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if let Some((_old, _new_path)) = parse_path_renamed_command(&cmd) {
            let res = self
                .source
                .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
            if self.mode != TypstViewMode::Source && self.can_preview(cx) {
                self.submit_source_to_preview(true, cx);
            }
            return res;
        }
        if let Some(deleted_path) = parse_path_deleted_command(&cmd) {
            self.source
                .update(cx, |src, cx| src.set_external_conflict(true, cx));
            let msg = TypstStrings::for_app(cx).file_deleted_notice(&deleted_path);
            self.emit_notice(NoticeLevel::Warning, msg, window, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(target) = parse_outline_jump_command(&cmd) {
            if target.entry_id.starts_with("info:") {
                return CommandDispatchResult::Handled;
            }
            if let Some((page_index, y_pt)) = parse_typst_outline_target(&target.entry_id) {
                self.preview.update(cx, |prev, cx| {
                    prev.go_to_page_offset(page_index, y_pt, cx);
                });
            }
            if target.source_line > 0 {
                let line_0 = target.source_line.saturating_sub(1);
                self.source.update(cx, |src, cx| {
                    src.navigate_to_line_and_column(line_0, 0, cx);
                });
            }
            return CommandDispatchResult::Handled;
        }
        if let Some(one_based_line) = parse_jump_line_command(&cmd) {
            self.jump_source_to_line_col(one_based_line, 1, window, cx);
            return CommandDispatchResult::Handled;
        }

        match cmd {
            DocumentCommand::ToggleViewMode => {
                if self.can_preview(cx) {
                    let next = self.mode.next_cycle();
                    self.set_mode(next, Some(window), cx);
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(mode) => {
                if let Some(target) = TypstViewMode::from_mode_str(&mode) {
                    if target != TypstViewMode::Source && !self.can_preview(cx) {
                        return CommandDispatchResult::Unsupported(format!(
                            "paged Typst document does not support view mode '{mode}'"
                        ));
                    }
                    self.set_mode(target, Some(window), cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "Typst document does not support view mode '{mode}'"
                    ))
                }
            }
            DocumentCommand::ShowDocumentOutline | DocumentCommand::ShowDocumentInfo => {
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref name) if self.dispatch_preview_custom(name, cx) => {
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref name)
                if name.starts_with(SAVE_AS_PATH_COMMAND_PREFIX) =>
            {
                if let Some(target_path) = parse_save_as_path_command(name) {
                    let result = self.execute_save(&target_path, false, window, cx);
                    let strings = TypstStrings::for_app(cx);
                    match result {
                        Ok(()) => self.emit_notice(
                            NoticeLevel::Info,
                            strings.saved_as_notice(&target_path),
                            window,
                            cx,
                        ),
                        Err(error) => self.emit_notice(
                            NoticeLevel::Error,
                            strings.save_failed_notice(&error.to_string()),
                            window,
                            cx,
                        ),
                    }
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save | DocumentCommand::SaveAs => {
                let res = self
                    .source
                    .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
                if self.mode != TypstViewMode::Source && self.can_preview(cx) {
                    self.submit_source_to_preview(true, cx);
                }
                res
            }
            DocumentCommand::Custom(ref name)
                if matches!(
                    name.as_str(),
                    "document:reload_from_disk"
                        | "document:overwrite_disk"
                        | "document:convert_encoding_utf8"
                        | "document:keep_original_encoding"
                ) =>
            {
                let res = self
                    .source
                    .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
                if self.mode != TypstViewMode::Source && self.can_preview(cx) {
                    self.submit_source_to_preview(true, cx);
                }
                cx.notify();
                res
            }
            other => {
                if self.mode == TypstViewMode::Preview {
                    CommandDispatchResult::Unsupported(format!(
                        "Typst preview mode does not support command '{other:?}'"
                    ))
                } else {
                    self.source.update(cx, |src, cx| {
                        src.dispatch_document_command(other, window, cx)
                    })
                }
            }
        }
    }

    fn dispatch_preview_custom(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        match name {
            "typst.zoom_in" => self.preview.update(cx, |p, cx| p.zoom_in(cx)),
            "typst.zoom_out" => self.preview.update(cx, |p, cx| p.zoom_out(cx)),
            "typst.zoom_reset" | "typst.actual_size" => {
                self.preview.update(cx, |p, cx| p.zoom_reset(cx))
            }
            "typst.fit_width" => self
                .preview
                .update(cx, |p, cx| p.set_fit_mode(TypstFitMode::Width, cx)),
            "typst.fit_page" => self
                .preview
                .update(cx, |p, cx| p.set_fit_mode(TypstFitMode::Page, cx)),
            "typst.prev_page" => self.preview.update(cx, |p, cx| p.prev_page(cx)),
            "typst.next_page" => self.preview.update(cx, |p, cx| p.next_page(cx)),
            "typst.recompile" => {
                if self.can_preview(cx) {
                    self.submit_source_to_preview(true, cx);
                }
            }
            _ => return false,
        }
        true
    }

    pub fn prepare_save(&self, mode: SaveMode, cx: &App) -> Result<PreparedSave> {
        self.source.read(cx).prepare_save(mode)
    }

    pub fn execute_save(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let previous_path = self.source.read(cx).file_path();
        self.source.update(cx, |src, cx| {
            src.execute_save(target_path, convert_to_utf8, cx)
        })?;
        let (new_path, is_dirty, title) = {
            let src = self.source.read(cx);
            (src.file_path(), src.is_dirty(), src.localized_title(cx))
        };
        let path_changed = previous_path != new_path;
        if path_changed && self.mode != TypstViewMode::Source && self.can_preview(cx) {
            // Recompile against the new `root_dir` / `main_path` so relative imports resolve.
            self.submit_source_to_preview(true, cx);
        }
        self.emit_pane_event(
            PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: is_dirty,
            },
            window,
            cx,
        );
        if path_changed {
            self.emit_pane_event(
                PaneItemEvent::TitleChanged {
                    item_id: self.item_id,
                    title,
                },
                window,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    #[must_use]
    pub fn encoding(&self, cx: &App) -> TextEncoding {
        self.source.read(cx).encoding()
    }

    #[must_use]
    pub fn has_external_conflict(&self, cx: &App) -> bool {
        self.source.read(cx).has_external_conflict()
    }

    pub fn discard_unsaved(
        &mut self,
        expected_owned_leases: usize,
        cx: &mut Context<Self>,
    ) -> Result<DiscardOutcome> {
        let outcome = self
            .source
            .update(cx, |src, _| src.discard_unsaved(expected_owned_leases))?;
        if self.mode != TypstViewMode::Source && self.can_preview(cx) {
            self.submit_source_to_preview(true, cx);
        }
        cx.notify();
        Ok(outcome)
    }

    pub fn checkpoint_discarded_recovery(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.source
            .update(cx, |src, _| src.checkpoint_discarded_recovery())
    }

    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.source.update(cx, |src, cx| src.reload_from_disk(cx))?;
        if self.mode != TypstViewMode::Source && self.can_preview(cx) {
            self.submit_source_to_preview(true, cx);
        }
        cx.notify();
        Ok(())
    }

    fn emit_pane_event(&self, event: PaneItemEvent, window: &mut Window, cx: &mut App) {
        if let Some(sink) = self.hooks.event_sink.clone() {
            window.defer(cx, move |window, cx| {
                sink(event, window, cx);
            });
        }
    }

    fn emit_notice(
        &self,
        level: NoticeLevel,
        message: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message,
            },
            window,
            cx,
        );
    }
}

fn parse_save_as_path_command(raw: &str) -> Option<PathBuf> {
    let target = raw.strip_prefix(SAVE_AS_PATH_COMMAND_PREFIX)?.trim();
    (!target.is_empty()).then(|| PathBuf::from(target))
}

/// Parses `"typst:heading:{idx}:{page_index}:{y_tenths}"` into `(page_index, y_pt)`.
pub(crate) fn parse_typst_outline_target(entry_id: &str) -> Option<(usize, f32)> {
    let rest = entry_id.strip_prefix("typst:heading:")?;
    let mut parts = rest.split(':');
    let _idx = parts.next()?;
    let page = parts.next()?.parse::<usize>().ok()?;
    let y_tenths = parts.next()?.parse::<i32>().ok()?;
    Some((page, (y_tenths as f32) * 0.1))
}
