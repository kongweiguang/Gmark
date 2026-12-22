// @author kongweiguang

//! Status-bar metadata and code-reading capability flags for the focused source pane.

use gmark_document_core::{FormatId, SourceAnchor, SourceSelection};
use gmark_plugin_sdk::StatusBarContribution;
use gmark_source_tools::SourceLanguage;
use gpui::{Context, SharedString};

use crate::i18n;
use crate::window::text_encoding_label;

use super::SourceSurfaceView;
use super::selection::SourceTextRange;

impl SourceSurfaceView {
    /// 返回当前视图在共享控制器中的源码字节选区。
    #[must_use]
    pub fn current_source_selection(&self) -> Option<SourceSelection> {
        Some(self.document.selection())
    }

    /// 将跨插件重建后传入的源码字节选区按当前文档长度安全钳制并同步到视图行状态。
    pub fn restore_source_selection(&mut self, selection: SourceSelection, cx: &mut Context<Self>) {
        let doc_len = self.document.len();
        let anchor_offset = selection.anchor.byte_offset.min(doc_len);
        let head_offset = selection.head.byte_offset.min(doc_len);
        let clamped = SourceSelection {
            anchor: SourceAnchor::new(anchor_offset, selection.anchor.affinity),
            head: SourceAnchor::new(head_offset, selection.head.affinity),
        };
        let _ = self.document.set_selection(clamped);
        let anchor_pt = self.point_for_doc_offset(anchor_offset);
        let focus_pt = self.point_for_doc_offset(head_offset);
        self.active_line = focus_pt.line;
        self.selection_anchor_line = Some(anchor_pt.line);
        let text_range = SourceTextRange::new(anchor_pt, focus_pt);
        self.selected_lines = Some(text_range.line_span());
        self.cross_line_selection = (!text_range.is_empty()).then_some(text_range);
        cx.notify();
    }

    /// 返回手动指定语言的纯文本未命名文档建议扩展名；自动检测或非纯文本格式返回 `None`。
    #[must_use]
    pub fn suggested_save_extension(&self) -> Option<String> {
        if self.format_id == FormatId::PLAIN_TEXT && self.source_language_manual {
            Some(self.source_language.preferred_extension().to_owned())
        } else {
            None
        }
    }

    /// 返回崩溃恢复且未绑定磁盘路径的文档是否必须走「另存为」路径。
    #[must_use]
    pub fn is_recovery_forced_save_as(&self) -> bool {
        self.is_recovered_from_crash() && self.file_path.is_none()
    }

    /// 在崩溃恢复重建时恢复显式指定的源码语法语言；仅对纯文本表面生效，未知名称安全忽略。
    pub fn restore_manual_source_language(
        &mut self,
        language_name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.format_id != FormatId::PLAIN_TEXT {
            return false;
        }
        let Some(language) = SourceLanguage::from_canonical_name(language_name)
            .or_else(|| SourceLanguage::from_alias(language_name))
        else {
            return false;
        };
        self.set_source_language(language, cx);
        true
    }

    /// 在视图被跨插件替换后同步释放所持有租约，避免 GPUI 延后回收期间虚高 `lease_count`。
    pub fn release_replaced_lease(&mut self) {
        self.document.release_replaced_lease();
    }

    /// 在分屏克隆等内部场景保留源视图的语法语言及手动覆盖标记。
    pub(crate) fn copy_source_language_state(
        &mut self,
        language: SourceLanguage,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_source_language(language, manual, cx);
    }

    /// Builds bottom status-bar metadata for the focused pane.
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (line, col) = self.cursor_line_and_column();
        let selection_chars = self.selection_grapheme_count();
        let mode_label = if self.is_paged() {
            "Paged Source"
        } else {
            "Source"
        };
        let language_label = if self.source_language_manual {
            self.source_language.display_name()
        } else {
            i18n::format_language_label_for_path(
                self.format_id.clone(),
                self.file_path.as_deref(),
                self.source_language,
            )
        };
        StatusBarContribution {
            mode_label: Some(SharedString::from(mode_label)),
            cursor_line: Some(line),
            cursor_column: Some(col),
            selection_chars,
            encoding_label: Some(SharedString::from(text_encoding_label(&self.encoding()))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: None,
            language_label: Some(SharedString::from(language_label)),
            read_only: self.is_read_only(),
            soft_wrap: Some(self.soft_wrap_enabled()),
            can_toggle_read_only: !self.encoding_read_only_locked,
            can_pick_language: self.format_id == FormatId::PLAIN_TEXT,
            can_toggle_soft_wrap: !self.is_paged(),
            custom_segments: Vec::new(),
        }
    }
}
