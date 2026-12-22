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

    /// 在不触发恢复日志重绑定的前提下应用源码语言与手动覆盖标记。
    ///
    /// 供未命名文档切换事务初始化候选视图、同步多窗格或失败回滚时调用，避免插件层重复写入
    /// 恢复元数据并确保事务期只有壳层这一唯一提交点；常规单视图选语言仍走 `SetSourceLanguage`。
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
        // 切换语言前先取消进行中的格式化任务，避免旧语言结果在切换后回写覆盖正文。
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
