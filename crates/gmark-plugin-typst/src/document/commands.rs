// @author kongweiguang

//! Command dispatch, snippet insertion, outline/line jumping, save/reload/discard, and
//! split-pane forking for [`TypstDocumentView`].

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::{MAX_SNIPPET_EXPANDED_BYTES, SnippetExpandError, SnippetScope};
use gmark_document_core::{SourceSelection, TextEncoding};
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

/// Built-in Typst snippet insertions dispatched via `typst.insert.*` custom commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypstSnippetKind {
    Heading,
    Bold,
    Italic,
    InlineMath,
    DisplayMath,
    CodeBlock,
    Table,
    Image,
    Outline,
    PageBreak,
}

impl TypstSnippetKind {
    /// Parses a `typst.insert.*` custom command identifier into a [`TypstSnippetKind`].
    #[must_use]
    pub fn from_command(name: &str) -> Option<Self> {
        match name {
            "typst.insert.heading" => Some(Self::Heading),
            "typst.insert.bold" => Some(Self::Bold),
            "typst.insert.italic" => Some(Self::Italic),
            "typst.insert.inline_math" => Some(Self::InlineMath),
            "typst.insert.display_math" => Some(Self::DisplayMath),
            "typst.insert.code_block" => Some(Self::CodeBlock),
            "typst.insert.table" => Some(Self::Table),
            "typst.insert.image" => Some(Self::Image),
            "typst.insert.outline" => Some(Self::Outline),
            "typst.insert.pagebreak" => Some(Self::PageBreak),
            _ => None,
        }
    }

    /// Returns `true` when this built-in Typst snippet interpolates the active selection.
    #[must_use]
    pub const fn uses_selection(self) -> bool {
        matches!(
            self,
            Self::Heading
                | Self::Bold
                | Self::Italic
                | Self::InlineMath
                | Self::DisplayMath
                | Self::CodeBlock
        )
    }

    /// Expands this built-in snippet while verifying `max_bytes` before allocating output.
    pub fn try_expand(
        self,
        selected: &str,
        max_bytes: usize,
    ) -> std::result::Result<(String, std::ops::Range<usize>), SnippetExpandError> {
        let required = match self {
            Self::Heading => 2usize.checked_add(selected.len()),
            Self::Bold | Self::Italic | Self::InlineMath => {
                let inner_len = if selected.is_empty() {
                    match self {
                        Self::Bold => "bold".len(),
                        Self::Italic => "italic".len(),
                        Self::InlineMath => "x".len(),
                        _ => 0,
                    }
                } else {
                    selected.len()
                };
                2usize.checked_add(inner_len)
            }
            Self::DisplayMath => {
                let inner_len = if selected.is_empty() {
                    "E = m c^2".len()
                } else {
                    selected.len()
                };
                4usize.checked_add(inner_len)
            }
            Self::CodeBlock => {
                if selected.is_empty() {
                    Some("```typ\n\n```".len())
                } else {
                    "```typ\n\n```".len().checked_add(selected.len())
                }
            }
            Self::Table => Some(
                "#table(\n  columns: 2,\n  [Header 1], [Header 2],\n  [Cell 1], [Cell 2],\n)\n"
                    .len(),
            ),
            Self::Image => Some("#image(\"image.png\", width: 80%)".len()),
            Self::Outline => Some("#outline()\n".len()),
            Self::PageBreak => Some("#pagebreak()\n".len()),
        }
        .ok_or(SnippetExpandError::Overflow)?;
        if required > max_bytes {
            return Err(SnippetExpandError::BudgetExceeded {
                required,
                max: max_bytes,
            });
        }
        Ok(self.expand(selected))
    }

    /// Computes `(replacement, relative_selection_start..relative_selection_end)` for `selected` text.
    #[must_use]
    pub fn expand(self, selected: &str) -> (String, std::ops::Range<usize>) {
        match self {
            Self::Heading => {
                if selected.is_empty() {
                    let s = "= ".to_owned();
                    let end = s.len();
                    (s, end..end)
                } else {
                    let s = format!("= {selected}");
                    let end = s.len();
                    (s, 2..end)
                }
            }
            Self::Bold => {
                let inner = if selected.is_empty() {
                    "bold"
                } else {
                    selected
                };
                let s = format!("*{inner}*");
                (s, 1..(1 + inner.len()))
            }
            Self::Italic => {
                let inner = if selected.is_empty() {
                    "italic"
                } else {
                    selected
                };
                let s = format!("_{inner}_");
                (s, 1..(1 + inner.len()))
            }
            Self::InlineMath => {
                let inner = if selected.is_empty() { "x" } else { selected };
                let s = format!("${inner}$");
                (s, 1..(1 + inner.len()))
            }
            Self::DisplayMath => {
                let inner = if selected.is_empty() {
                    "E = m c^2"
                } else {
                    selected
                };
                let s = format!("$ {inner} $");
                (s, 2..(2 + inner.len()))
            }
            Self::CodeBlock => {
                if selected.is_empty() {
                    let s = "```typ\n\n```".to_owned();
                    (s, 7..7)
                } else {
                    let s = format!("```typ\n{selected}\n```");
                    (s, 7..(7 + selected.len()))
                }
            }
            Self::Table => {
                let s =
                    "#table(\n  columns: 2,\n  [Header 1], [Header 2],\n  [Cell 1], [Cell 2],\n)\n"
                        .to_owned();
                let start = s.find("Header 1").unwrap_or(s.len());
                let end = start.saturating_add("Header 1".len()).min(s.len());
                (s, start..end)
            }
            Self::Image => {
                let s = "#image(\"image.png\", width: 80%)".to_owned();
                let start = 8;
                let end = start + "image.png".len();
                (s, start..end)
            }
            Self::Outline => {
                let s = "#outline()\n".to_owned();
                let end = s.len();
                (s, end..end)
            }
            Self::PageBreak => {
                let s = "#pagebreak()\n".to_owned();
                let end = s.len();
                (s, end..end)
            }
        }
    }
}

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

    /// Inserts or wraps the active source selection with a Typst syntax snippet.
    pub fn insert_typst_snippet(
        &mut self,
        snippet: TypstSnippetKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode == TypstViewMode::Preview || !self.capabilities(cx).editable {
            return false;
        }
        let range = self.source.read(cx).document().selection().range();
        let selected = if snippet.uses_selection() {
            match self
                .source
                .read(cx)
                .read_selection_exact(range.clone(), MAX_SNIPPET_EXPANDED_BYTES)
            {
                Ok(text) => text,
                Err(err) => {
                    let msg = format!("cannot insert Typst snippet: {err}");
                    self.emit_notice(NoticeLevel::Error, SharedString::from(msg), window, cx);
                    return false;
                }
            }
        } else {
            String::new()
        };
        let (replacement, rel_sel) = match snippet.try_expand(&selected, MAX_SNIPPET_EXPANDED_BYTES)
        {
            Ok(result) => result,
            Err(err) => {
                let msg = format!("cannot insert Typst snippet: {err}");
                self.emit_notice(NoticeLevel::Error, SharedString::from(msg), window, cx);
                return false;
            }
        };
        let inserted = self.source.update(cx, |src, cx| {
            src.replace_document_range(range.clone(), &replacement, cx)
        });
        if !inserted {
            return false;
        }
        let caret_start = range.start.saturating_add(rel_sel.start as u64);
        let caret_end = range.start.saturating_add(rel_sel.end as u64);
        self.source.update(cx, |src, cx| {
            let _ = src
                .document()
                .set_selection(SourceSelection::from_range(caret_start..caret_end, false));
            src.focus_active_selection_line_preserving_selection(window, cx);
        });
        cx.notify();
        true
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
            if self.can_preview(cx) {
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
            DocumentCommand::ShowDocumentOutline => CommandDispatchResult::Handled,
            DocumentCommand::ShowDocumentInfo => CommandDispatchResult::Unsupported(
                "Typst document delegates Document Info to workbench modal".to_owned(),
            ),
            // The Typst document uses Typst semantics and compilation pipelines exclusively. Overwriting in any view mode is strictly prohibited.
            DocumentCommand::SetSourceLanguage(_) => CommandDispatchResult::Unsupported(
                "source language override is not supported for Typst documents".to_owned(),
            ),
            DocumentCommand::Custom(ref name)
                if let Some(snippet) = TypstSnippetKind::from_command(name) =>
            {
                if self.insert_typst_snippet(snippet, window, cx) {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "cannot insert Typst snippet '{name}' in current read-only/preview mode"
                    ))
                }
            }
            DocumentCommand::Custom(ref name)
                if let Some(qualified_id) =
                    gmark_plugin_source::parse_insert_snippet_command(name) =>
            {
                if self.mode == TypstViewMode::Preview || !self.capabilities(cx).editable {
                    return CommandDispatchResult::Unsupported(format!(
                        "cannot insert snippet '{name}' in current read-only/preview mode"
                    ));
                }
                if let Some(entry) =
                    gmark_plugin_source::SourceSnippetProvider::find_snippet(qualified_id, cx)
                    && !entry.matches_scope(SnippetScope::Typst, None)
                    && !entry.matches_scope(SnippetScope::Source, Some("typst"))
                {
                    let msg = format!("snippet '{qualified_id}' does not match Typst scope");
                    self.emit_notice(
                        NoticeLevel::Warning,
                        SharedString::from(msg.clone()),
                        window,
                        cx,
                    );
                    return CommandDispatchResult::Unsupported(msg);
                }
                let res = self
                    .source
                    .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
                cx.notify();
                res
            }
            DocumentCommand::Custom(ref name) if name == "typst.jump_to_preview" => {
                if !self.can_preview(cx) || self.mode == TypstViewMode::Preview {
                    return CommandDispatchResult::Unsupported(
                        "typst.jump_to_preview is unavailable in current view mode".to_owned(),
                    );
                }
                let _ = self.jump_preview_to_cursor(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref name) if self.dispatch_preview_custom(name, window, cx) => {
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref name) if name.starts_with(SAVE_AS_PATH_COMMAND_PREFIX) => {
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
                if self.can_preview(cx) {
                    self.submit_source_to_preview_with_options(true, true, cx);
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
                if self.can_preview(cx) {
                    self.submit_source_to_preview_with_options(true, true, cx);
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

    fn dispatch_preview_custom(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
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
                    self.submit_source_to_preview_with_options(true, true, cx);
                }
            }
            "typst.next_error" => {
                if !self.preview.read(cx).diagnostics().is_empty() {
                    if self.mode == TypstViewMode::Source && self.can_preview(cx) {
                        self.set_mode(TypstViewMode::Split, Some(window), cx);
                    }
                    self.preview
                        .update(cx, |p, cx| p.jump_next_diagnostic(window, cx));
                }
            }
            "typst.toggle_diagnostics" => {
                if !self.preview.read(cx).diagnostics().is_empty() {
                    if self.mode == TypstViewMode::Source && self.can_preview(cx) {
                        self.set_mode(TypstViewMode::Split, Some(window), cx);
                        self.preview.update(cx, |p, cx| p.expand_diagnostics(cx));
                    } else {
                        self.preview
                            .update(cx, |p, cx| p.toggle_diagnostics_expanded(cx));
                    }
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
        // Always trigger a fresh background compile on Save so edits to external `#include`d
        // files/images and `OnSave` compile cadence refresh immediately on Ctrl+S.
        if self.can_preview(cx) {
            self.submit_source_to_preview_with_options(true, true, cx);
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
        if self.can_preview(cx) {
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
        if self.can_preview(cx) {
            self.submit_source_to_preview_with_options(true, true, cx);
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
