// @author kongweiguang

use super::*;

mod clipboard_snapshot;
pub(crate) mod smart_paste;

pub(crate) use clipboard_snapshot::{
    BoundedPlainTextClipboard, read_bounded_plain_text_clipboard, read_paste_clipboard,
};

impl gpui::EventEmitter<smart_paste::PasteIntent> for Block {}

/// 测试 App 使用 GPUI 的隔离剪贴板；生产路径先确认原生写入成功，
/// 调用方才能删除选区，避免剪贴板被占用时静默丢失文本。
///
/// 用 `cx.is_test()` 而不是 `cfg(test)`，让独立集成测试里的真实
/// GPUI 测试窗口同样走隔离剪贴板，不接触宿主系统剪贴板。
pub(crate) fn accept_native_cut_clipboard(cx: &App, text: &str) -> bool {
    if cx.is_test() {
        return true;
    }
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
        .is_ok()
}

impl Block {
    /// Treats native clipboard acceptance as a precondition so a failed Cut never loses selected text.
    pub fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_selection_range.is_some() {
            cx.propagate();
            return;
        }
        if self.guard_input_command(crate::blocks::BlockInputCommand::Cut, window, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        let Some(selected_text) = self
            .display_text()
            .get(self.selected_range.clone())
            .map(str::to_owned)
        else {
            cx.stop_propagation();
            return;
        };
        if !accept_native_cut_clipboard(cx, &selected_text) {
            cx.emit(BlockEvent::RequestClipboardFailure);
            cx.stop_propagation();
            return;
        }

        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        cx.write_to_clipboard(ClipboardItem::new_string(selected_text));
        self.replace_text_in_range(None, "", window, cx);
        cx.stop_propagation();
    }

    /// 键盘与菜单粘贴统一由视图读取一次剪贴板快照并分派，块只校验输入门禁。
    pub fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::Paste, window, cx) {
            return;
        }
        if self.kind().is_separator() && !self.uses_raw_text_editing() {
            return;
        }
        cx.emit(smart_paste::PasteIntent::Smart);
    }

    /// 显式纯文本粘贴与普通粘贴共用同一次视图快照读取，只改变分派意图。
    pub fn on_paste_as_plain_text(
        &mut self,
        _: &PasteAsPlainText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guard_input_command(
            crate::blocks::BlockInputCommand::PasteAsPlainText,
            window,
            cx,
        ) {
            return;
        }
        if self.kind().is_separator() && !self.uses_raw_text_editing() {
            return;
        }
        cx.emit(smart_paste::PasteIntent::PlainText);
    }

    /// 应用已经由视图识别并限长的纯文本/行内 Markdown，避免块内再次读取剪贴板。
    pub(crate) fn apply_pasted_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.is_table_cell() {
            let flattened = normalized.replace('\n', " ");
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, &flattened, None, false, cx);
            return;
        }
        if !self.uses_raw_text_editing() && normalized.contains('\n') {
            // 视图已处理普通多行块拆分；引号内保留现有换行语义。
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, &normalized, None, false, cx);
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        let range = self.selected_range.clone();
        self.replace_text_in_visible_range(range, &normalized, None, false, cx);
    }

    /// 把已转换的单行 Markdown 链接/图片解析为行内片段并替换当前选区。
    pub(crate) fn paste_inline_markdown(&mut self, markdown: &str, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        if self.editor_selection_range.is_some() {
            cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                text: markdown.to_owned(),
                selected_range_relative: None,
                mark_inserted_text: false,
                undo_kind: UndoCaptureKind::NonCoalescible,
            });
            return;
        }
        if self.is_table_cell() || self.uses_raw_text_editing() {
            self.apply_pasted_text(markdown, cx);
            return;
        }
        let clean_selected = self.selection_clean_range();
        let (leading, tail) = self.record.title.split_at(clean_selected.start);
        let (_, trailing) = tail.split_at(clean_selected.end.saturating_sub(clean_selected.start));
        let mut next_title = leading;
        next_title.append_tree(InlineTextTree::from_markdown(markdown));
        let caret = next_title.visible_text().len();
        next_title.append_tree(trailing);
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.apply_title_edit(
            next_title,
            caret,
            crate::blocks::TitleEditOptions::default(),
            cx,
        );
    }

    /// 把块类型映射为纯识别模型的输入语义场景，表格单元格优先于原始模式。
    pub(crate) fn smart_paste_surface(&self) -> smart_paste::PasteSurface {
        if self.is_table_cell() {
            return smart_paste::PasteSurface::TableCell;
        }
        match self.kind() {
            BlockKind::MathBlock => smart_paste::PasteSurface::Formula,
            BlockKind::CodeBlock { .. } | BlockKind::MermaidBlock => {
                smart_paste::PasteSurface::Code
            }
            _ if self.uses_raw_text_editing() || self.is_source_raw_mode() => {
                smart_paste::PasteSurface::Source
            }
            _ => smart_paste::PasteSurface::Live,
        }
    }
}
