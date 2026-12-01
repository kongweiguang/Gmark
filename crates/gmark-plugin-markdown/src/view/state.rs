// @author kongweiguang

//! `MarkdownView` 只读状态查询、分离门禁与壳层贡献（状态栏/工具栏/大纲）。

use std::path::{Path, PathBuf};

use gmark_document_core::{DocumentCapabilities, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_workbench::{
    DetachGuard, DocumentCommand, OutlineContribution, OutlineEntryContribution,
    StatusBarContribution, ToolbarContribution, ToolbarItemContribution,
};
use gpui::{App, Context, EntityId, SharedString};

use crate::blocks::BlockKind;
use crate::find_replace::MarkdownFindState;
use crate::link_completion::WorkspaceLinkCompletionState;
use crate::table::TableCellRectangle;
use crate::tree::DocumentTree;

use super::mode::{MarkdownNavigationEntry, clamp_split_ratio};
use super::shared_doc::{SharedMarkdownDocument, markdown_encoding_label};
use super::{CrossBlockSelection, MarkdownView, MarkdownViewEvent, MarkdownViewMode};

impl MarkdownView {
    /// 返回底层共享文档租约句柄（供测试与集成核验）。
    #[must_use]
    pub fn document(&self) -> &SharedMarkdownDocument {
        &self.document
    }

    /// 返回当前共享文档标识。
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        self.document.document_id()
    }

    /// 返回当前绑定的磁盘文件路径（未命名文档返回 `None`）。
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        self.file_path.clone()
    }

    /// 返回当前文档展示标题。
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| SharedString::from("Untitled.md"))
    }

    /// 返回按当前界面语言本地化的文档展示标题（未命名文档随中英文切换）。
    #[must_use]
    pub fn localized_title(&self, cx: &App) -> SharedString {
        if let Some(name) = self
            .file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
        {
            return name;
        }
        SharedString::from(crate::i18n::markdown_strings(cx).untitled_document)
    }

    /// 返回是否存在未落盘修改。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty()
    }

    /// 返回当前文档编码。
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.document.encoding()
    }

    /// 返回当前窗格私有的 Markdown 视图模式（绝不与兄弟窗格共享）。
    #[must_use]
    pub const fn view_mode(&self) -> MarkdownViewMode {
        self.view_mode
    }

    /// 切换本窗格独立的视图模式，并同步块的只读态、替换栏可见性与无障碍修订号。
    pub fn set_view_mode(&mut self, mode: MarkdownViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        if mode.is_read_only_projection() {
            self.find_state.replace_visible = false;
        }
        let read_only = self.is_editing_blocked();
        self.set_all_blocks_read_only(read_only, cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ViewModeChanged(mode));
        cx.notify();
    }

    /// 返回 Split 模式下源码/预览列的分割比例。
    #[must_use]
    pub const fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// 更新本窗格独立的 Split 分割比例。
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let clamped = clamp_split_ratio(ratio);
        if (self.split_ratio - clamped).abs() < f32::EPSILON {
            return;
        }
        self.split_ratio = clamped;
        cx.notify();
    }

    /// 返回当前是否因非 UTF-8 编码锁定或正在重载而禁止写入。
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.encoding_read_only_locked || self.reloading
    }

    /// 返回当前视图是否禁止所有内容修改（含非 UTF-8 锁定、磁盘重载中与 `Preview` 只读模式）。
    #[must_use]
    pub fn is_editing_blocked(&self) -> bool {
        self.is_read_only() || self.view_mode.is_read_only_projection()
    }

    /// 返回是否处于非 UTF-8 只读门禁锁定状态。
    #[must_use]
    pub const fn is_encoding_read_only_locked(&self) -> bool {
        self.encoding_read_only_locked
    }

    /// 返回是否存在待解决的磁盘外部冲突。
    #[must_use]
    pub const fn has_external_conflict(&self) -> bool {
        self.has_external_conflict
    }

    /// 标记外部磁盘冲突状态（供文件监听与回归测试调用）。
    pub fn set_external_conflict(&mut self, conflict: bool, cx: &mut Context<Self>) {
        self.has_external_conflict = conflict;
        cx.notify();
    }

    /// 标记进行中保存状态（用于驱动 `can_detach` 防护）。
    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    /// 标记进行中磁盘重载状态（用于驱动 `can_detach` 防护）。
    pub fn set_reloading(&mut self, reloading: bool, cx: &mut Context<Self>) {
        self.reloading = reloading;
        cx.notify();
    }

    /// 返回当前只读文档块树引用。
    #[must_use]
    pub fn tree(&self) -> &DocumentTree {
        &self.tree
    }

    /// 返回当前查找与替换状态机引用。
    #[must_use]
    pub fn find_state(&self) -> &MarkdownFindState {
        &self.find_state
    }

    /// 返回当前活动的链接补全会话状态（如有）。
    #[must_use]
    pub fn link_completion(&self) -> Option<&WorkspaceLinkCompletionState> {
        self.link_completion.as_ref()
    }

    /// 返回当前活跃块 ID。
    #[must_use]
    pub const fn active_block_id(&self) -> Option<EntityId> {
        self.active_block_id
    }

    /// 设置当前活跃块 ID（供无障碍与测试定位使用）。
    pub fn set_active_block_id(&mut self, id: Option<EntityId>, cx: &mut Context<Self>) {
        self.active_block_id = id;
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 返回后退导航历史栈。
    #[must_use]
    pub fn back_history(&self) -> &[MarkdownNavigationEntry] {
        &self.back_history
    }

    /// 返回前进导航历史栈。
    #[must_use]
    pub fn forward_history(&self) -> &[MarkdownNavigationEntry] {
        &self.forward_history
    }

    /// 返回无障碍修订号（模式、折叠或内容变更时单调递增）。
    #[must_use]
    pub const fn accessibility_revision(&self) -> u64 {
        self.accessibility_revision
    }

    /// 返回 Go-To-Line 浮动条是否打开。
    #[must_use]
    pub const fn is_go_to_line_visible(&self) -> bool {
        self.go_to_visible
    }

    /// 返回当前跨块选区快照（如有）。
    #[must_use]
    pub fn cross_block_selection(&self) -> Option<&CrossBlockSelection> {
        self.cross_block_selection.as_ref()
    }

    /// 设置或清空当前跨块选区。
    pub fn set_cross_block_selection(
        &mut self,
        selection: Option<CrossBlockSelection>,
        cx: &mut Context<Self>,
    ) {
        self.cross_block_selection = selection;
        cx.notify();
    }

    /// 返回当前活动的表格单元格矩形选区（如有）。
    #[must_use]
    pub fn table_selection(&self) -> Option<(EntityId, &TableCellRectangle)> {
        self.table_selection
            .as_ref()
            .map(|(entity_id, rect)| (*entity_id, rect))
    }

    /// 更新当前表格单元格矩形选区。
    pub fn set_table_selection(
        &mut self,
        selection: Option<(EntityId, TableCellRectangle)>,
        cx: &mut Context<Self>,
    ) {
        self.table_selection = selection;
        cx.notify();
    }

    /// 返回当前配置的恢复目录（如有）。
    #[must_use]
    pub fn recovery_dir(&self) -> Option<&Path> {
        self.recovery_dir.as_deref()
    }

    /// 检查全部可见 `Block`、已挂载 `SourceLine` 及查找/替换/跳转 `TextInput` 是否存在活跃 IME 组合。
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        if self.find_state.has_active_ime(cx) || self.go_to_input.read(cx).has_ime_composition() {
            return true;
        }
        if self
            .source_line_views
            .values()
            .any(|line| line.read(cx).has_ime_composition())
        {
            return true;
        }
        if self
            .table_cells
            .values()
            .any(|binding| binding.cell.read(cx).has_ime_composition())
        {
            return true;
        }
        self.tree
            .visible_blocks()
            .iter()
            .any(|visible| visible.entity.read(cx).has_ime_composition())
    }

    /// 评估防卸载门禁：拦截 `saving || reloading || active_ime`。
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        if self.saving {
            return DetachGuard::Saving;
        }
        if self.reloading {
            return DetachGuard::Reloading;
        }
        if self.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// 依据当前视图模式与非 UTF-8 只读门禁计算真实可用文档能力（供命令面板/菜单消费，根治 BUG-06）。
    #[must_use]
    pub fn capabilities(&self) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::markdown();
        if self.encoding_read_only_locked {
            caps.editable = false;
            caps.replaceable = false;
            caps.read_only_forced = true;
        } else if self.view_mode.is_read_only_projection() {
            caps.editable = false;
            caps.replaceable = false;
        }
        caps
    }

    /// 返回当前光标 1-based `(line, column)`。
    #[must_use]
    pub fn cursor_line_and_column(&self) -> (usize, usize) {
        let head = self.document.selection().head.byte_offset;
        let line_u64 = self.document.line_for_offset(head).unwrap_or(0);
        let col = self
            .document
            .line_range(line_u64)
            .map(|range| head.saturating_sub(range.start))
            .unwrap_or(0);
        (
            line_u64.saturating_add(1).min(usize::MAX as u64) as usize,
            col.saturating_add(1).min(usize::MAX as u64) as usize,
        )
    }

    /// 生成底部状态栏贡献（共享文档状态只放底部状态栏，不在 Tab 与正文间增加常驻条）。
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (line, column) = self.cursor_line_and_column();
        let selection_range = self.document.selection().range();
        let selection_chars = (selection_range.end > selection_range.start)
            .then_some((selection_range.end - selection_range.start) as usize);
        let text = self.document.text();
        let word_count = count_words(&text);
        // `Workbench` 状态栏左侧已展示本地化的“共享文档 · N 个视图”，右侧不再重复输出英文 `Shared (N)`。
        let custom_segments = Vec::new();
        StatusBarContribution {
            mode_label: Some(SharedString::from(self.view_mode.status_label())),
            cursor_line: Some(line),
            cursor_column: Some(column),
            selection_chars,
            encoding_label: Some(SharedString::from(markdown_encoding_label(
                &self.document.encoding(),
            ))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: Some(word_count),
            language_label: Some(SharedString::from("Markdown")),
            read_only: self.is_rendered_read_only(),
            custom_segments,
        }
    }

    /// 生成顶部局部工具栏贡献（视图模式切换按钮）。
    #[must_use]
    pub fn toolbar_contribution(&self) -> ToolbarContribution {
        let modes = [
            (MarkdownViewMode::Live, "markdown.mode.live", "Live"),
            (MarkdownViewMode::Source, "markdown.mode.source", "Source"),
            (MarkdownViewMode::Split, "markdown.mode.split", "Split"),
            (
                MarkdownViewMode::Preview,
                "markdown.mode.preview",
                "Preview",
            ),
        ];
        let items = modes
            .into_iter()
            .map(|(mode, id, label)| ToolbarItemContribution {
                id: SharedString::from(id),
                label: SharedString::from(label),
                icon: None,
                command: DocumentCommand::SetViewMode(mode.as_session_str().to_owned()),
                active: self.view_mode == mode,
                disabled: false,
            })
            .collect();
        ToolbarContribution { items }
    }

    /// 生成按当前界面语言本地化的顶部局部工具栏贡献。
    #[must_use]
    pub fn localized_toolbar_contribution(&self, cx: &App) -> ToolbarContribution {
        let ui = crate::i18n::markdown_strings(cx);
        let modes = [
            (MarkdownViewMode::Live, "markdown.mode.live", ui.mode_live),
            (
                MarkdownViewMode::Source,
                "markdown.mode.source",
                ui.mode_source,
            ),
            (
                MarkdownViewMode::Split,
                "markdown.mode.split",
                ui.mode_split,
            ),
            (
                MarkdownViewMode::Preview,
                "markdown.mode.preview",
                ui.mode_preview,
            ),
        ];
        let items = modes
            .into_iter()
            .map(|(mode, id, label)| ToolbarItemContribution {
                id: SharedString::from(id),
                label: SharedString::from(label),
                icon: None,
                command: DocumentCommand::SetViewMode(mode.as_session_str().to_owned()),
                active: self.view_mode == mode,
                disabled: false,
            })
            .collect();
        ToolbarContribution { items }
    }

    /// 返回专注模式是否开启。
    #[must_use]
    pub const fn is_focus_mode(&self) -> bool {
        self.focus_mode
    }

    /// 返回打字机模式是否开启。
    #[must_use]
    pub const fn is_typewriter_mode(&self) -> bool {
        self.typewriter_mode
    }

    /// 返回文档大纲请求可见态。
    #[must_use]
    pub const fn is_outline_visible(&self) -> bool {
        self.outline_visible
    }

    /// 由 `DocumentTree` 标题投影生成文档大纲，支持 `JumpToOutline` 精准跳转。
    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        let raw_lines: Vec<&str> = self
            .prepared_projection
            .as_ref()
            .map(|proj| proj.lines.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let mut line_search_cursor = 0usize;

        for (index, visible) in self.tree.visible_blocks().iter().enumerate() {
            let block = visible.entity.read(cx);
            let BlockKind::Heading { level } = block.kind() else {
                continue;
            };
            let title = block.display_text().trim().to_owned();
            let entry_id: SharedString = block
                .presentation_fold_key
                .clone()
                .unwrap_or_else(|| SharedString::from(format!("heading:{level}:{index}")));
            let source_line = find_heading_source_line(&raw_lines, &title, line_search_cursor)
                .unwrap_or(index + 1);
            line_search_cursor = source_line;
            if self.active_block_id == Some(visible.entity.entity_id()) {
                active_entry_id = Some(entry_id.clone());
            }
            entries.push(OutlineEntryContribution {
                id: entry_id,
                title: SharedString::from(title),
                level,
                source_line,
            });
        }

        OutlineContribution {
            entries,
            active_entry_id,
        }
    }
}

fn find_heading_source_line(lines: &[&str], title: &str, start_from_line: usize) -> Option<usize> {
    let needle = title.trim();
    if needle.is_empty() {
        return None;
    }
    for (idx, line) in lines.iter().enumerate().skip(start_from_line) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') && trimmed.contains(needle) {
            return Some(idx + 1);
        }
    }
    None
}

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}
