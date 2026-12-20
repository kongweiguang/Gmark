// @author kongweiguang

//! Manual source-language selection and language-sensitive cache invalidation.

use gmark_source_tools::SourceLanguage;
use gpui::Context;

use crate::highlight::highlight_language_key;

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Applies a manual language picker selection and invalidates every language-sensitive cache.
    pub fn set_source_language(&mut self, language: SourceLanguage, cx: &mut Context<Self>) {
        self.apply_source_language(language, true, cx);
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
