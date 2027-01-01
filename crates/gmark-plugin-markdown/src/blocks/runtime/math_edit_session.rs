// @author kongweiguang

//! Session-based lifecycle for dual-editing in Live formula editor (synchronizes 2D graphic editor with LaTeX source code).

use gpui::{Context, Window};

use super::*;
use crate::blocks::state::UndoCaptureKind;

impl Block {
    pub fn begin_inline_math_edit(
        &mut self,
        source: &str,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() || self.math_state_mut().edit_session.is_some() {
            return;
        }
        if self
            .display_text()
            .get(range.clone())
            .is_none_or(|current| current != source)
        {
            return;
        }
        crate::blocks::dismiss_all_transient_block_menus(cx);
        self.clear_inline_projection();
        self.math_state_mut().edit_inline_range = Some(range);
        self.math_state_mut().palette_anchor_y = Some(window.mouse_position().y);
        match crate::math_edit::MathEditSession::begin(source, self.document_revision) {
            Ok(session) => {
                self.math_state_mut().edit_session = Some(session);
                self.ensure_math_structure_focus_handle(cx)
                    .focus(window, cx);
            }
            Err(_) => {
                // Unsupported or malformed inline LaTeX still gets a source
                // surface. It is never promoted to a structure session that
                // could rewrite unknown commands.
                self.math_state_mut().edit_session = None;
                self.ensure_math_source_focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    /// Starts or ends the visual editor around focus changes. Source mutations
    /// are already published by each command, so losing focus never restores an
    /// older formula snapshot.
    pub fn sync_math_edit_focus(
        &mut self,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let editing_math = self.kind() == BlockKind::MathBlock
            || self.math_state_mut().edit_inline_range.is_some();
        if !editing_math {
            self.math_state_mut().edit_session = None;
            self.math_state_mut().edit_inline_range = None;
            return false;
        }
        if !focused {
            self.finish_math_edit(cx);
            return false;
        }
        if self.math_state_mut().edit_session.is_none() {
            let raw = self.current_math_raw();
            match crate::math_edit::MathEditSession::begin(&raw, self.document_revision) {
                Ok(session) => {
                    self.math_state_mut().edit_session = Some(session);
                    if self.math_state_mut().palette_anchor_y.is_none() {
                        self.math_state_mut().palette_anchor_y = Some(window.mouse_position().y);
                    }
                    if self.kind() == BlockKind::MathBlock && !self.is_math_source_focused(window) {
                        self.ensure_math_structure_focus_handle(cx)
                            .focus(window, cx);
                    }
                }
                Err(crate::math_edit::MathEditSessionError::UnsupportedStructure)
                | Err(crate::math_edit::MathEditSessionError::InvalidSource)
                | Err(crate::math_edit::MathEditSessionError::InvalidBody) => {
                    // Unsupported or malformed LaTeX remains statically rendered and
                    // source-editable; never expose structure controls that could rewrite it.
                    self.math_state_mut().edit_session = None;
                }
                Err(crate::math_edit::MathEditSessionError::StaleSource) => {
                    self.math_state_mut().edit_session = None;
                }
            }
        }
        false
    }

    /// Clears the transient math-edit surface only when it is actually active, because
    /// render-driven focus synchronization must not invalidate an already static block.
    pub fn finish_math_edit(&mut self, cx: &mut Context<Self>) {
        let had_edit_state = self.math_state_mut().edit_session.is_some()
            || self.math_state_mut().edit_inline_range.is_some()
            || self.math_state_mut().marked_range.is_some()
            || self.math_state_mut().source_marked_range.is_some()
            || self.math_state_mut().source_selected_range != (0..0)
            || self.math_state_mut().source_selection_reversed
            || self.math_state_mut().source_is_selecting
            || self.math_state_mut().palette_anchor_y.is_some();

        self.math_state_mut().edit_session = None;
        self.math_state_mut().edit_inline_range = None;
        self.math_state_mut().marked_range = None;
        self.math_state_mut().source_marked_range = None;
        self.math_state_mut().source_selected_range = 0..0;
        self.math_state_mut().source_selection_reversed = false;
        self.math_state_mut().source_is_selecting = false;
        self.math_state_mut().palette_anchor_y = None;
        if had_edit_state {
            cx.notify();
        }
    }

    /// Exiting the formula editing state: The block-level formula (`BlockKind::MathBlock`) actively
    /// blurs to avoid reentrancy in the next frame by `sync_math_edit_focus`. Only the inline
    /// formula reappears in the current text block by `self.focus_handle`.
    pub fn exit_math_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_math_edit(cx);
        if self.kind() == BlockKind::MathBlock {
            window.blur(cx);
        } else {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    pub fn on_math_dismiss(
        &mut self,
        _: &gmark_ui::actions::DismissTransientUi,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.math_state_mut().edit_session.is_some()
            || self.math_state_mut().edit_inline_range.is_some()
            || self.kind() == BlockKind::MathBlock
        {
            self.exit_math_edit(window, cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn current_math_raw(&self) -> String {
        if let Some(range) = self.math_state().and_then(|m| m.edit_inline_range.as_ref()) {
            return self
                .display_text()
                .get(range.clone())
                .unwrap_or_default()
                .to_owned();
        }
        self.record
            .raw_fallback
            .as_deref()
            .unwrap_or_else(|| self.display_text())
            .to_owned()
    }

    /// Aligns the structured session after a local block transaction has been
    /// published to the document Rope. Calls from other owners intentionally
    /// skip this method, so the next commit/cancel observes a stale revision.
    pub fn rebase_math_edit_after_local_revision(&mut self, revision: gmark_document::Revision) {
        let current = self.current_math_raw();
        if let Some(session) = self.math_state_mut().edit_session.as_mut() {
            let recent_cursor = session.editor().cursor().clone();
            if session
                .acknowledge_local_publish(revision, &current)
                .is_err()
            {
                // Undo/redo and external revisions are authoritative. Reparse
                // them instead of letting a stale session overwrite the slice,
                // then restore the last slot only when it still exists.
                if session.reload_authoritative(&current, revision).is_ok() {
                    let _ = session.editor_mut().set_cursor(recent_cursor);
                } else {
                    // Unclosed LaTeX documents (such as `\frac{`) only degrade the 2D session
                    // temporarily. They will never clear `math_edit_inline_range`. Once closed, the
                    // 2D editing session will be restored automatically.
                    self.math_state_mut().edit_session = None;
                }
            }
        } else if (self.kind() == BlockKind::MathBlock
            || self.math_state_mut().edit_inline_range.is_some())
            && let Ok(session) = crate::math_edit::MathEditSession::begin(&current, revision)
        {
            self.math_state_mut().edit_session = Some(session);
        }
        self.document_revision = revision;
    }

    /// Attempt to automatically restore the 2D structured session after fixing the source code (e.g., completing the closing curly braces).
    pub fn try_recover_math_edit_session(&mut self) {
        if self.math_state_mut().edit_session.is_some() {
            return;
        }
        if self.kind() != BlockKind::MathBlock && self.math_state_mut().edit_inline_range.is_none()
        {
            return;
        }
        let current = self.current_math_raw();
        if let Ok(session) =
            crate::math_edit::MathEditSession::begin(&current, self.document_revision)
        {
            self.math_state_mut().edit_session = Some(session);
        }
    }

    /// In the source or degrade state, a LaTeX template is inserted at the caret position, and the cursor automatically lands within the first `{}`.
    pub fn insert_math_source_template(&mut self, template: &str, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            return false;
        }
        let (selection, _) = self.math_source_selection();
        let caret_in_template = template
            .find("{}")
            .map(|idx| idx + 1)
            .unwrap_or(template.len());
        let ok = self.replace_math_source_text_in_range(
            selection,
            template,
            Some(caret_in_template..caret_in_template),
            false,
            UndoCaptureKind::NonCoalescible,
            cx,
        );
        if ok {
            self.try_recover_math_edit_session();
            cx.notify();
        }
        ok
    }

    pub fn execute_math_command_live(
        &mut self,
        command: gmark_math_edit::MathEditCommand,
        undo_kind: UndoCaptureKind,
        cx: &mut Context<Self>,
    ) -> bool {
        let current = self.current_math_raw();
        let edit = {
            let Some(session) = self.math_state_mut().edit_session.as_mut() else {
                return false;
            };
            let changed = session
                .execute(command)
                .map(|result| result.changed)
                .unwrap_or(false);
            if !changed {
                return false;
            }
            let revision = self.document_revision;
            let result = self
                .math_state_mut()
                .edit_session
                .as_mut()
                .map(|session| session.source_edit(revision, &current));
            match result {
                Some(Ok(edit)) => edit,
                Some(Err(_)) | None => {
                    self.math_state_mut().edit_session = None;
                    cx.notify();
                    return false;
                }
            }
        };

        if edit.next_raw == current {
            return false;
        }

        let inline_title = self
            .math_state()
            .and_then(|m| m.edit_inline_range.as_ref())
            .map(|range| {
                let mut title = self.record.title.clone();
                let valid = title.replace_inline_math_source(range.clone(), &edit.next_raw);
                (valid, title)
            });
        if inline_title.as_ref().is_some_and(|(valid, _)| !valid) {
            self.math_state_mut().edit_session = None;
            cx.notify();
            return false;
        }

        self.prepare_undo_capture(undo_kind, cx);
        if let Some((_, title)) = inline_title {
            if let Some(range) = self.math_state_mut().edit_inline_range.as_mut() {
                range.end = range.start.saturating_add(edit.next_raw.len());
            }
            self.record.set_title(title);
        } else {
            self.record
                .set_title(InlineTextTree::plain(edit.next_raw.clone()));
        }
        self.sync_render_cache();
        self.math_state_mut().preview_key = None;
        self.math_state_mut().render_error = None;
        self.mark_changed(cx);
        true
    }

    pub fn execute_math_palette_command(
        &mut self,
        command: gmark_math_edit::MathEditCommand,
        cx: &mut Context<Self>,
    ) -> bool {
        self.execute_math_command_live(command, UndoCaptureKind::NonCoalescible, cx)
    }
}
