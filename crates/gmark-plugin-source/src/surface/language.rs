// @author kongweiguang

//! Manual source-language selection and language-sensitive cache invalidation.

use gmark_document_core::FormatId;
use gmark_plugin_sdk::CommandDispatchResult;
use gmark_source_tools::SourceLanguage;
use gpui::Context;

use crate::highlight::highlight_language_key;

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Applies a manual language picker selection and invalidates every language-sensitive cache.
    pub fn set_source_language(&mut self, language: SourceLanguage, cx: &mut Context<Self>) {
        self.apply_source_language(language, true, cx);
    }

    /// Apply the source code language and manual overwrite markers without triggering the re-binding of recovery logs.
    ///
    /// Called when switching between candidate views for transaction initialization, synchronizing
    /// multiple panes, or performing rollback in case of failures. This prevents duplicate writes
    /// at the plugin level and ensures that only the shell acts as the single commit point during
    /// transactions. For regular single-view language selection, `SetSourceLanguage` is still used.
    pub(crate) fn apply_source_language_without_recovery(
        &mut self,
        raw: &str,
        manual: bool,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.format_id != FormatId::PLAIN_TEXT {
            return CommandDispatchResult::Unsupported(
                "source language override is only supported for plain text documents".to_owned(),
            );
        }
        let Some(language) =
            SourceLanguage::from_canonical_name(raw).or_else(|| SourceLanguage::from_alias(raw))
        else {
            return CommandDispatchResult::Unsupported(format!(
                "source plugin does not recognize language '{raw}'"
            ));
        };
        // Before switching languages, cancel the ongoing formatting task to prevent the old language results from overwriting the text after the switch.
        self.cancel_formatting(cx);
        self.apply_source_language(language, manual, cx);
        CommandDispatchResult::Handled
    }

    /// Applies detected or manual identity while preserving the picker's explicit-override bit.
    pub(super) fn apply_source_language(
        &mut self,
        language: SourceLanguage,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        if self.source_language == language {
            if self.source_language_manual != manual {
                self.source_language_manual = manual;
                cx.notify();
            }
            return;
        }
        self.source_language = language;
        self.source_language_manual = manual;
        self.highlight.invalidate();
        self.reading_aids_key = None;
        self.scope_headers.clear();
        self.sticky_highlights.clear();
        self.sticky_overlay_height_px = 0.0;
        self.pending_collapsed_folds.clear();
        self.wrapped_layout_key = None;
        self.fold_snapshot_revision = None;
        self.fold_window = None;
        self.fold_generation = self.fold_generation.wrapping_add(1);
        if let Some(cancellation) = self.fold_cancellation.take() {
            cancellation.cancel();
        }
        let line_count = self.line_count();
        self.fold_projection.set_regions(line_count, Vec::new());
        self.invalidate_symbols();
        let language_key = highlight_language_key(language);
        for entity in self.row_lines.values() {
            entity.update(cx, |line, cx| {
                line.set_syntax_highlight(language_key, None, None, cx);
            });
        }
        self.maybe_schedule_symbol_refresh(cx);
        self.maybe_schedule_fold_refresh(cx);
        cx.notify();
    }
}
